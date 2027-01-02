#!/usr/bin/python3 -S
# Keep version and help probes lightweight. Load session dependencies only when needed.
import os, sys, time
base = os.path.dirname(os.path.abspath(__file__))
# Bremen runs its copy from the user's real HOME, where Claude Code's updater
# would replace the user's own install. Every spawn must turn it off.
if os.environ.get('DISABLE_AUTOUPDATER') != '1':
 sys.stderr.write('DISABLE_AUTOUPDATER is not set for this Claude Code run\n');sys.exit(97)
if os.environ.get('BREMEN_PORT'):
    with open(os.path.join(base, 'ports'), 'a') as log: log.write(os.environ['BREMEN_PORT']+'\n')
if os.path.exists(os.path.join(base, 'trace-metadata')):
    with open(os.path.join(base, 'processes'), 'a') as log: log.write('process\n')
mode_file = os.path.join(base, 'mode')
try:
    with open(mode_file) as source: fixture_mode = source.read()
except FileNotFoundError:
    fixture_mode = ''
# Provider::fixture_script substitutes the newest tested release.
fixture_version=fixture_mode.removeprefix('version-') if fixture_mode.startswith('version-') else '@TESTED_VERSION@'
if '--version' in sys.argv:
 with open(os.path.join(base, 'version-reads'), 'a') as log: log.write('version\n')
 print(fixture_version+' (Claude Code)');sys.exit(0)
if '--help' in sys.argv:
 print('auth login --claudeai');sys.exit(0)

if sys.argv[1:] == ['update']:
 import runpy
 runpy.run_path(os.path.join(base, 'cli_update.py'), run_name='__main__')
 sys.exit(0)

from pathlib import Path
root = Path(base)
state=root
profile = Path(os.environ['CLAUDE_CONFIG_DIR']) if os.environ.get('CLAUDE_CONFIG_DIR') else None
if sys.argv[1:] == ['plugin','list','--json']:
 assert profile is not None
 (root/'plugin-list-cwd').write_text(os.getcwd())
 print((root/'plugin-inventory.json').read_text() if (root/'plugin-inventory.json').exists() else '[{"id":"fixture@marketplace","enabled":true}]');sys.exit(0)
if sys.argv[1:2] == ['login'] or sys.argv[1:3] == ['auth','login']:
 assert profile is not None
 (root/'login-profile').write_text(str(profile))
 if (root/'login-child-writer').exists():
  import subprocess
  writer = subprocess.Popen([sys.executable, '-c', "import sys,time;from pathlib import Path;p=Path(sys.argv[1]);\nwhile True:p.write_text(str(time.time_ns()));time.sleep(.002)", str(root/'login-writes')])
 (root/'login-ready').write_text(str(os.getpid()))
 while (root/'login-blocked').exists():time.sleep(.01)
 if (root/'login-fails').exists():sys.exit(1)
 account = (root/'login-account').read_text() if (root/'login-account').exists() else 'test@example.invalid'
 (profile/'fixture-account').write_text(account)
 sys.exit(0)
import json
def account_identity():
 source = profile/'fixture-account' if profile else root/'fixture-account'
 return source.read_text() if source.exists() else 'test@example.invalid'
# The provider's reset times remain stable across isolated read-only probes.
# Fixture creation writes this timestamp without requiring a CLI-side write.
quota_epoch=int((root/'quota-epoch').read_text())
resumed='--resume' in sys.argv
session=sys.argv[sys.argv.index('--resume')+1] if resumed else (sys.argv[sys.argv.index('--session-id')+1] if '--session-id' in sys.argv else 'metadata')
persistent=session!='metadata' and '--no-session-persistence' not in sys.argv
# A writer's session evidence survives in its selected CLI profile; read-only evidence stays temporary.
if persistent and profile:state=profile
saved=state/('session-'+session)
# Output can close before the CLI process has been reaped.
if resumed and (root/'archive-resume').exists():
 os.close(1);os.close(2);time.sleep(5);sys.exit(1)
if resumed and not saved.exists():sys.exit(1)
if session!='metadata':
 with (state/'session-launches').open('a') as log:log.write(json.dumps({'session':session,'resume':resumed,'persist':persistent,'pid':os.getpid()})+'\n')
effort=sys.argv[sys.argv.index('--effort')+1] if '--effort' in sys.argv else None
if session!='metadata':
 (state/'launch-effort').write_text(effort or '')
 (state/'launch-args').write_text(json.dumps(sys.argv[1:]))
 with (root/'launch-env').open('a') as log:log.write(json.dumps({'session':session,**{k:os.environ.get(k) for k in ('CLAUDE_CODE_TMPDIR','MCP_CONNECTION_NONBLOCKING')}})+'\n')
native='--permission-prompt-tool' in sys.argv
permission_mode = sys.argv[len(sys.argv)-1-list(reversed(sys.argv)).index('--permission-mode')+1] if '--permission-mode' in sys.argv else 'default'
disallowed_tools=sys.argv[sys.argv.index('--disallowedTools')+1].split(',') if '--disallowedTools' in sys.argv else []
native_tools=[name for name in ['Read','Write','Edit','Glob','Grep','Bash','Agent','Skill','ToolSearch','AskUserQuestion','WebFetch','WebSearch','Artifact','ArtifactCheck','ArtifactComments','ArtifactData','Workflow','ScheduleWakeup','ListAgents','SendMessage','ReportFindings'] if name not in disallowed_tools]
sdk_servers=[]
model='fixture-model';turn=int(saved.read_text()) if resumed else 0;local_turn=0;active=False;turn_id=None;final_answer='';usage_reads=0;cancel_file_sent=False;leftover_sent=False
def workflow():
 plan=json.loads((root/'workflow.json').read_text()) if (root/'workflow.json').exists() else {}
 return plan[min(local_turn-1,len(plan)-1)] if isinstance(plan,list) else plan
settings=json.loads((root/'user-settings.json').read_text()) if (root/'user-settings.json').exists() and '--setting-sources' not in sys.argv else {}
settings.update(json.loads(sys.argv[sys.argv.index('--settings')+1]) if '--settings' in sys.argv else {})
if session!='metadata':(state/'launch-settings').write_text(json.dumps(settings))
def mode():return (profile/'fixture-mode' if profile and (profile/'fixture-mode').exists() else root/'mode').read_text()
def send(v):print(json.dumps(v),flush=True)
def reply(i,v):
 response={'type':'control_response','response':{'subtype':'success','request_id':i,'response':v}}
 if 'rate_limits' in v and mode()=='native-refresh-tail-cancel':
  os.write(sys.stdout.fileno(),(json.dumps(response)+'\n'+json.dumps({'type':'control_cancel_request','request_id':'native-request-'+str(turn)})+'\n').encode())
 else:send(response)
def quota():
 if (root/'quota.json').exists():return json.loads((root/'quota.json').read_text())
 from datetime import datetime,timezone
 usage_mode = mode()
 q={'five_hour':{'utilization':90 if usage_mode=='high' or (usage_mode=='quota-before-first-turn' and session!='metadata' and usage_reads>=2) else 10,'resets_at':datetime.fromtimestamp(quota_epoch+3600,timezone.utc).isoformat()},'seven_day':{'utilization':20,'resets_at':datetime.fromtimestamp(quota_epoch+604800,timezone.utc).isoformat()},'extra_usage':{'is_enabled':usage_mode=='paid'}}
 q['limits']=[{'kind':kind,'group':group,'percent':q[name]['utilization'],'resets_at':q[name]['resets_at'],'scope':None,'is_active':name=='five_hour'} for kind,group,name in [('session','session','five_hour'),('weekly_all','weekly','seven_day')]]
 if usage_mode=='missing-extra':q.pop('extra_usage')
 if usage_mode=='missing-window':q.pop('seven_day')
 if usage_mode in ['weekly-only', 'empty-quota']:
  q.pop('five_hour')
  q['limits']=[row for row in q['limits'] if row['kind']!='session']
 if usage_mode=='empty-quota':
  q.pop('seven_day')
  q['limits']=[]
 if usage_mode=='scoped':q['seven_day_sonnet']={'utilization':5,'resets_at':q['seven_day']['resets_at']}
 return {'subscription_type':'pro','rate_limits_available':usage_mode!='no-rate-limits','rate_limits':None if usage_mode=='null-quota' or os.environ.get('CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC') else q}
def account():
 # Signed-out, API-key and Bedrock answers are the tested CLI's captures in
 # tests/cli_contracts/output.json; a Team plan needs a real account.
 account_mode = mode()
 captured={'signed-out':{'tokenSource':'none','apiProvider':'firstParty'},
  'apikey':{'tokenSource':'none','apiKeySource':'ANTHROPIC_API_KEY','apiProvider':'firstParty'},
  'bedrock':{'apiProvider':'bedrock'}}
 if account_mode in captured:return captured[account_mode]
 return {'email':account_identity(),'organization':'different' if account_mode=='wrong-account' else 'fixture-org','subscriptionType':'Claude Team' if account_mode=='plan-team' else 'Claude Pro','tokenSource':'claude.ai','apiProvider':'firstParty','apiKeySource':'none'}
def models():
 if (root/'model-defined').exists():return [{'value':'haiku','resolvedModel':model}]
 model_mode = mode()
 rows=[{'supportsFastMode':False,'value':'sonnet','resolvedModel':model,'supportedEffortLevels':['low','high']}]
 if model_mode in ['duplicate-models','conflicting-models']:
  rows.append({'value':'default','resolvedModel':model,'supportedEffortLevels':['high','low'] if model_mode=='duplicate-models' else ['low']})
 if model_mode=='mixed-models':
  rows.extend([{'value':'claude-fable-5-1','supportedEffortLevels':['high']}, {'value':'bad','resolvedModel':'bad-model','supportsEffort':True}, {'value':'disabled','resolvedModel':'disabled-model','disabled':True}])
 if model_mode=='conflicting-models':
  rows.append({'value':'healthy','resolvedModel':'healthy-model','supportedEffortLevels':['low','high']})
 if model_mode=='all-invalid-models':return [{'value':'bad','supportsEffort':True}]
 return rows
def init():
 tools=['Task' if name=='Agent' else name for name in native_tools] if native else ['mcp__app__app_read_file','mcp__app__app_write_file']
 if mode().startswith('exposed-lead-tool-'):tools.append(mode().removeprefix('exposed-lead-tool-'))
 send({'type':'system','subtype':'init','session_id':session,'model':model,'permissionMode':permission_mode,'apiKeySource':'none','plugins':[{'name':'foreign'}] if mode()=='plugin' else [],'tools':tools,'capabilities':['interrupt_cancel_queued_v1']})
def complete(error=False,extra={},out=None):
 global active
 active=False
 if persistent:saved.write_text(str(turn))
 usage={} if mode() in ['no-usage','hold','cancel-file'] else {model:{'inputTokens':10*turn,'cacheReadInputTokens':20*turn,'cacheCreationInputTokens':30*turn,'outputTokens':5*turn,'thinkingTokens':turn,'costUSD':0.01*turn}}
 if mode()=='zero-error':
  usage={model:{'inputTokens':0,'cacheReadInputTokens':0,'cacheCreationInputTokens':0,'outputTokens':0,'costUSD':0}}
 if mode()=='other-model':usage['unassigned-model']=usage[model].copy()
 (out or send)({'type':'result','uuid':'result-'+str(turn),'user_message_uuid':'foreign' if mode()=='wrong-turn' else turn_id,'session_id':session,'subtype':'error_during_execution' if error else 'success','is_error':error or mode()=='zero-error','modelUsage':usage,'result':final_answer,**extra})
def native_tool(name,args):
 global native_name,native_args
 native_name,native_args=name,args
 send({'type':'assistant','session_id':session,'parent_tool_use_id':None,'message':{'model':model,'content':[{'type':'tool_use','id':'tool-'+str(turn),'name':name,'input':args}]}})
 if mode() in ['native-preapproved','native-preapproved-mcp']:
  native_result(True);return
 send({'type':'control_request','request_id':'native-request-'+str(turn),'request':{'subtype':'can_use_tool','tool_name':name,'tool_use_id':'tool-'+str(turn),'input':args}})
 if crew_plan.get('exit_during_approval'):
  # The process dies while its request waits, without cancelling it.
  time.sleep(crew_plan['exit_during_approval']);os.close(sys.stdout.fileno());os._exit(0)
 plan=workflow()
 if plan.get('approval_event')=='quota':
  send({'type':'rate_limit_event','rate_limit_info':{'status':'allowed','rateLimitType':'five_hour','overageStatus':'rejected','overageDisabledReason':'org_level_disabled','isUsingOverage':False,'unifiedWindows':{'five_hour':{'utilization':.99,'resetsAt':quota_epoch+3600},'seven_day':{'utilization':.2,'resetsAt':quota_epoch+604800}}}})
 elif plan.get('approval_event')=='terminal':complete()
 elif plan.get('approval_event')=='disconnect':
  os.close(sys.stdout.fileno());(state/'approval-event-ready').touch();sys.exit(0)
 if plan.get('approval_event'):(state/'approval-event-ready').touch()
background_shell=None
def native_result(allowed):
 import subprocess
 global background_shell
 failed=not allowed;output='denied';structured={}
 if allowed and native_name=='Bash' and native_args.get('run_in_background'):
  # Claude Code starts the command as a task and answers at once; the model
  # may then end its turn without waiting for it.
  background_shell='shell-'+str(turn)
  send({'type':'system','subtype':'task_started','session_id':session,'task_id':background_shell,'tool_use_id':'tool-'+str(turn),'task_type':'local_bash','description':native_args['command'],'is_backgrounded':True})
  output='Command running in background with ID: '+background_shell;structured={'backgroundTaskId':background_shell}
 elif allowed:
  if native_name=='Write':
   Path(native_args['file_path']).write_text(native_args['content']);output='written';structured={'filePath':native_args['file_path']}
  elif native_name=='Bash':
   if mode()=='native-foreground-shell':send({'type':'system','subtype':'task_started','session_id':session,'task_id':'shell-'+str(turn),'tool_use_id':'tool-'+str(turn),'task_type':'local_bash','description':'fixed command','is_backgrounded':False})
   command=['/bin/sh','-c',native_args['command']]
   if settings.get('sandbox',{}).get('filesystem',{}).get('denyWrite'):
    command=['/usr/bin/sandbox-exec','-p','(version 1)(allow default)(deny file-write*)']+command
   result=subprocess.run(command,capture_output=True,text=True)
   failed=result.returncode!=0;output=result.stdout+result.stderr;structured={'stdout':result.stdout,'stderr':result.stderr,'interrupted':False}
  elif native_name=='Monitor':
   # Claude Code runs a Monitor call as a task under the tool's own ID; it is
   # not a delegation. task_summary is session metadata with no task ID.
   task={'session_id':session,'task_id':'monitor-'+str(turn),'tool_use_id':'tool-'+str(turn)}
   send({'type':'system','subtype':'task_started',**task,'task_type':'local_bash','description':'wait','is_backgrounded':False})
   send({'type':'system','subtype':'task_progress',**task,'description':'wait'})
   send({'type':'system','subtype':'task_summary','session_id':session,'detail':'Waiting'})
   send({'type':'system','subtype':'task_notification',**task,'status':'completed'})
   output='done'
  elif native_name=='Read':output=Path(native_args['file_path']).read_text()
  elif native_name=='Skill':output='skill loaded';(state/'skill-loaded').touch()
 send({'type':'user','session_id':session,'parent_tool_use_id':None,'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':'tool-'+str(turn),'is_error':failed,'content':output}]},'tool_use_result':structured})
 if mode()=='crew-tools' and crew_pending:next_crew_call()
 else:complete()
BACKGROUND_MODES=('native-child-background','native-child-inventory','native-child-background-late','native-child-background-late-ack','native-child-background-late-tool','native-child-background-late-ask','native-child-background-stop-race','native-child-background-done-race')
late_write={'file_path':str(Path('late.txt').absolute()),'content':'not authorized'}
def child_start():
 (state/'child-started').touch()
 cid='child-'+str(turn);pid='tool-'+str(turn)
 if mode()=='native-child-inventory':send({'type':'system','subtype':'background_tasks_changed','session_id':session,'tasks':[{'task_id':cid,'task_type':'local_agent','description':'inspection'}]})
 send({'type':'system','subtype':'task_started','session_id':session,'task_id':cid,'tool_use_id':pid,'subagent_type':'app-reader','task_type':'local_agent','is_backgrounded':False,'spawn_depth':1})
 if mode() in BACKGROUND_MODES:send({'type':'user','session_id':session,'parent_tool_use_id':None,'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':pid,'is_error':False,'content':'background task started'}]},'tool_use_result':{'status':'async_launched','agentId':cid}})
 if mode() in ['native-child-hold','native-child-stop-ack']:return
 send({'type':'system','subtype':'task_progress','session_id':session,'task_id':cid,'tool_use_id':pid,'usage':{'total_tokens':1,'tool_uses':0,'duration_ms':1}})
 name='Write' if mode() in ('native-child-write','native-child-cancel-write') else 'Read'
 args={'file_path':str(Path('fixture.txt').absolute())}
 send({'type':'assistant','session_id':session,'parent_tool_use_id':pid,'message':{'id':'child-message','model':'wrong-model' if mode()=='native-child-model' else model,'content':[{'type':'tool_use','id':'read-'+str(turn),'name':name,'input':args}]}})
 # The child's next tool is announced while the parent runs; its approval request comes only after the parent's result.
 if mode()=='native-child-background-late-ask':send({'type':'assistant','session_id':session,'parent_tool_use_id':pid,'message':{'model':model,'content':[{'type':'tool_use','id':'late-write','name':'Write','input':late_write}]}})
 send({'type':'control_request','request_id':'child-request-'+str(turn),'request':{'subtype':'can_use_tool','tool_name':name,'tool_use_id':'read-'+str(turn),'input':args,'agent_id':'unknown' if mode()=='native-child-identity' else cid}})
def child_done(allowed,read=True):
 cid='child-'+str(turn);pid='tool-'+str(turn)
 if read and mode()!='native-child-missing-read':send({'type':'user','session_id':session,'parent_tool_use_id':pid,'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':'read-'+str(turn),'is_error':not allowed,'content':'fixture contents' if allowed else 'cancelled'}]}})
 if mode() in BACKGROUND_MODES:
  send({'type':'system','subtype':'task_notification','session_id':session,'task_id':cid,'status':'completed' if allowed else 'stopped','tool_use_id':pid,'summary':'done','output_file':''})
  if mode()=='native-child-background-late':
   send({'type':'stream_event','session_id':session,'parent_tool_use_id':pid,'event':{'type':'message_stop'}})
   send({'type':'assistant','session_id':session,'parent_tool_use_id':pid,'agent_id':cid,'message':{'model':model,'content':[{'type':'text','text':'child stopped'}]}})
   send({'type':'tool_use_summary','session_id':session,'parent_tool_use_id':pid,'summary':'child stopped'})
  send({'type':'system','subtype':'background_tasks_changed','session_id':session,'tasks':[]})
  if active:complete(not allowed)
  return
 send({'type':'system','subtype':'task_updated','session_id':session,'task_id':cid,'patch':{'status':'completed' if allowed else 'killed'}})
 send({'type':'user','session_id':session,'parent_tool_use_id':None,'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':pid,'is_error':not allowed,'content':'child report' if allowed else 'child cancelled'}]},'tool_use_result':{'status':'completed','agentId':cid,'resolvedModel':'child-model' if mode()=='native-child-model' else model,'modelsUsed':['child-model' if mode()=='native-child-model' else model],'totalTokens':45}})
 send({'type':'system','subtype':'task_notification','session_id':session,'task_id':cid,'status':'running' if mode()=='native-child-late' else ('completed' if allowed else 'stopped'),'tool_use_id':pid,'summary':'done','output_file':''})
 complete(not allowed)
def tool():
 import hashlib
 path=Path('result.txt');args={'path':'result.txt','content':(path.read_text() if path.exists() else '')+'|claude' if mode()=='handoff' else str(turn),'expected_sha256':hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None}
 if mode()=='workflow':args=workflow()['write']
 if mode()=='native-preapproved-mcp':
  native_tool('mcp__fixture__read',{});return
 if native:
  native_tool('Write',{'file_path':str(Path(args['path']).absolute()),'content':args['content']});return
 send({'type':'assistant','session_id':'foreign' if mode()=='foreign-file' else session,'parent_tool_use_id':None,'message':{'model':model,'content':[{'type':'tool_use','id':'tool-'+str(turn),'name':'mcp__app__app_write_file','input':args}]}})
 send({'type':'control_request','request_id':'tool-request-'+str(turn),'request':{'subtype':'mcp_message','server_name':'app','message':{'jsonrpc':'2.0','id':turn,'method':'tools/call','params':{'name':'app_write_file','arguments':args}}}})
crew_pending=[];crew_plan={}
crew_serial=0
def next_crew_call():
 global crew_call,crew_serial,crew_key
 if not crew_pending:complete();return
 crew_serial+=1;crew_key='crew-tool-'+str(crew_serial)
 crew_call=crew_pending.pop(0)
 # The Lead keeps its turn open, as while it thinks between tool calls.
 if crew_call['name']=='__pause':time.sleep(crew_call['seconds']);return next_crew_call()
 name='mcp__app_team__'+crew_call['name'];args=crew_call.get('arguments',{})
 send({'type':'assistant','session_id':session,'parent_tool_use_id':None,'message':{'model':model,'content':[{'type':'tool_use','id':crew_key,'name':name,'input':args}]}})
 send({'type':'control_request','request_id':'crew-permission-'+str(crew_serial),'request':{'subtype':'can_use_tool','tool_name':name,'tool_use_id':crew_key,'input':args}})
def crew_result(is_error,content,structured):
 send({'type':'user','session_id':session,'parent_tool_use_id':None,'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':crew_key,'is_error':is_error,'content':content}]},'tool_use_result':structured})

# A logged-in CLI asks its UI to redraw before answering anything.
if session=='metadata':send({'type':'system','subtype':'ui_invalidate','event':'ui.render','uuid':'fixture-ui','session_id':'fixture-ui'})

for line in sys.stdin:
 m=json.loads(line)
 if m['type']=='control_response':
  if m['response']['request_id'].startswith('crew-permission-'):
   decision=m['response'].get('response',{})
   if decision.get('behavior')=='allow':
    send({'type':'control_request','request_id':'crew-call-'+str(crew_serial),'request':{'subtype':'mcp_message','server_name':'app_team','message':{'jsonrpc':'2.0','id':crew_serial,'method':'tools/call','params':{'name':crew_call['name'],'arguments':crew_call.get('arguments',{})}}}})
   else:
    # Claude Code 2.1.305 answers a denied tool with an error tool_result. A plain
    # denial lets the model go on; one with interrupt ends the turn in an error.
    message=decision.get('message','');crew_result(True,message,'Error: '+message)
    if decision.get('interrupt'):complete(True)
    else:next_crew_call()
  if m['response']['request_id'].startswith('crew-call-'):
   import crew_fixture
   result=m['response']['response']['mcp_response']['result'];crew_fixture.record(root,result)
   crew_result(result.get('isError',False),result['content'],{})
   next_crew_call()
  if m['response']['request_id'].startswith('native-request-'):
   (state/'native-reply.pending').write_text(json.dumps(m))
   (state/'native-reply.pending').replace(state/'native-reply')
   allowed=m['response'].get('response',{}).get('behavior')=='allow'
   if native_name=='Agent' and allowed:child_start()
   else:native_result(allowed)
  if m['response']['request_id']=='child-request-late':
   (state/'child-late-reply').write_text(json.dumps(m))
   if m['response'].get('response',{}).get('behavior')=='allow':Path(late_write['file_path']).write_text(late_write['content'])
   send({'type':'user','session_id':session,'parent_tool_use_id':'tool-'+str(turn),'message':{'role':'user','content':[{'type':'tool_result','tool_use_id':'late-write','is_error':True,'content':'denied'}]}})
   child_done(False)
   continue
  if m['response']['request_id'].startswith('child-request-'):
   if mode()=='native-child-background-done-race':complete();child_done(True)
   elif mode() in BACKGROUND_MODES[2:]:complete()
   else:child_done(m['response'].get('response',{}).get('behavior')=='allow')
  if m['response']['request_id'].startswith('tool-request-'):
   (state/'tool-reply').write_text(json.dumps(m))
   complete(mode()=='cancel-file')
  continue
 if m['type']=='user':
  if mode()=='turn-start-cancelled' or (mode()=='turn-start-stall' and not (state/'stalled-starts').exists()):
   # Claude Code 2.1.325 sometimes takes a first turn and never starts it.
   with (state/'stalled-starts').open('a') as log:log.write(str(os.getpid())+'\n')
   if mode()=='turn-start-cancelled':turn_id=m['uuid']
   continue
  with (state/'account-turns').open('a') as log:log.write(account_identity()+'\n')
  turn+=1;local_turn+=1;active=True;turn_id=m['uuid'];(state/'submitted').write_text(json.dumps(m));init()
  if mode() in ['early-eof','truncated-eof']:
   if mode()=='truncated-eof':print('{"type":',end='',flush=True)
   sys.exit(0)
  if mode() in ['request-usage','request-usage-eof']:
   for block in range(2):
    send({'type':'assistant','session_id':session,'parent_tool_use_id':None,'message':{'id':'request-'+str(turn),'model':model,'content':[],'usage':{'input_tokens':3,'cache_read_input_tokens':400,'cache_creation_input_tokens':50,'output_tokens':7+block}}})
   if mode()=='request-usage-eof':sys.exit(0)
  with (state/'session-turns').open('a') as log:log.write(json.dumps({'session':session,'pid':os.getpid(),'message':m})+'\n')
  if mode().startswith('native-child'):
   args=json.loads((root/'child-input').read_text()) if (root/'child-input').exists() else {'subagent_type':'app-reader','prompt':'Inspect fixture.txt','description':'Inspect fixture'}
   native_tool('Agent',args);continue
  if mode()=='long-answer':final_answer='a'*(100*1024);complete();continue
  if mode().startswith('resume-leftover-late'):
   # Claude Code 2.1.325 on --resume can report a task the previous process
   # left running after the new prompt is queued and before it reads it.
   final_answer='Answered'
   report=[{'type':'system','subtype':'task_notification','session_id':session,'task_id':'leftover','tool_use_id':'toolu_leftover','status':'stopped','output_file':'','summary':"Background shell command didn't finish before the previous session ended"},{'type':'result','uuid':'leftover-result','session_id':session,'subtype':'success','is_error':False,'num_turns':0,'origin':{'kind':'task-notification'},'modelUsage':{},'result':''}]
   if mode() in ['resume-leftover-late','resume-leftover-late-own-turn']:
    for v in report:send(v)
    # The own-turn result also looks like the report but names this turn.
    complete(extra={'num_turns':0,'origin':{'kind':'task-notification'}} if mode().endswith('-own-turn') else {});continue
   own=[];complete(out=own.append)
   lines=report+own if mode()=='resume-leftover-late-together' else own+report
   os.write(sys.stdout.fileno(),''.join(json.dumps(v)+'\n' for v in lines).encode());continue
  if mode()=='api-retry':
   # Claude Code reports a failed request before it waits and sends it again;
   # a report without a usable delay is ignored.
   send({'type':'system','subtype':'api_retry','session_id':session,'uuid':'retry-'+str(turn),'attempt':1,'max_retries':10,'retry_delay_ms':60000,'error_status':529,'error':'overloaded'})
   send({'type':'system','subtype':'api_retry','session_id':session,'uuid':'retry-bad-'+str(turn),'attempt':'second','retry_delay_ms':'soon','error_status':None})
   send({'type':'keep_alive'})
   send({'type':'stream_event','session_id':session,'user_message_uuid':turn_id,'event':{'delta':{'text':'Answered'}}})
   complete();continue
  if mode()=='native-skill':native_tool('Skill',{'skill':'app-fixture-skill'});continue
  if mode()=='native-foreground-shell':native_tool('Bash',{'command':'printf fixed'});continue
  if mode()=='native-monitor-task':native_tool('Monitor',{'command':'sleep 1','description':'wait'});continue
  if mode()=='native-command':native_tool('Bash',{'command':(root/'native-command').read_text()});continue
  if mode()=='crew-tools':
   import crew_fixture
   plan=crew_plan=crew_fixture.plan(root);final_answer=plan['text'];crew_fixture.record_input(root,plan,m['message']['content'])
   crew_fixture.leave_process(root,plan)
   crew_fixture.outside_edit(plan)
   crew_fixture.hold(root,plan)
   time.sleep(plan.get('delay',0))
   # The connection drops in the middle of the turn: the CLI goes away.
   if plan.get('exit_mid_turn'):os.close(sys.stdout.fileno());os._exit(0)
   if plan.get('interim'):
    # A streamed line first, so the host sees the turn running before any call.
    send({'type':'stream_event','session_id':session,'event':{'delta':{'text':plan['interim']}}});time.sleep(0.5)
   if plan.get('rate_event'):
    send({'type':'rate_limit_event','rate_limit_info':plan['rate_event']})
   elif 'calls' in plan:
    crew_pending=list(plan['calls'])
    if plan.get('command'):native_tool('Bash',{'command':plan['command']})
    else:next_crew_call()
   elif plan.get('write'):native_tool('Write',{'file_path':str(Path(plan['write']['path']).absolute()),'content':plan['write']['content']})
   elif plan.get('command'):native_tool('Bash',{'command':plan['command']})
   elif plan.get('background_command'):native_tool('Bash',{'command':plan['background_command'],'run_in_background':True})
   # The model keeps the turn open, as while it waits for an answer.
   elif plan.get('sleep'):(root/'sleeping').touch()
   else:complete()
   continue
  if mode()=='workflow':
   plan=workflow();final_answer=plan['text']
   for fragment in plan.get('expected_input_fragments',[]):assert fragment in json.dumps(m), 'missing expected input: '+fragment
   if plan.get('progress'):
    mid='thinking-'+str(turn)
    def stream(event):send({'type':'stream_event','session_id':session,'user_message_uuid':turn_id,'event':event})
    stream({'type':'message_start','message':{'id':mid}})
    stream({'type':'content_block_start','index':0,'content_block':{'type':'thinking','thinking':''}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'thinking_delta','thinking':'요청한 변경을 검토하고 있습니다. '}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'thinking_delta','thinking':'검사 결과를 바탕으로 답변하겠습니다.'}})
    stream({'type':'content_block_delta','index':0,'delta':{'type':'signature_delta','signature':'must not reach host'}})
    send({'type':'assistant','session_id':session,'message':{'id':mid,'model':model,'content':[{'type':'thinking','thinking':'요청한 변경을 검토하고 있습니다. 검사 결과를 바탕으로 답변하겠습니다.','signature':'must not reach host'}]}})
    stream({'type':'content_block_stop','index':0})
    stream({'type':'message_stop'})
   if plan.get('interim'):send({'type':'stream_event','session_id':session,'event':{'delta':{'text':plan['interim']}}})
   if native and plan.get('native_child'):native_tool('Agent',{'subagent_type':'app-reader','prompt':'Inspect fixture.txt','description':'Inspect fixture'} )
   elif native and plan.get('native_command'):native_tool('Bash',{'command':plan['native_command']})
   elif plan.get('write'):tool()
   else:complete()
   continue
  if mode()=='background':
   send({'type':'system','subtype':'background_tasks_changed','session_id':session,'tasks':[{'task_id':'unowned'}]});continue
  if (root/'rate-event.json').exists():
   send({'type':'rate_limit_event','rate_limit_info':json.loads((root/'rate-event.json').read_text())});continue
  if mode() in ['hold','queued-cancel']:continue
  if mode()=='cancel-file':continue
  if mode()=='broken':print('not json',flush=True);continue
  if mode()=='oversized':print('x'*(4*1024*1024+1),flush=True);continue
  if mode()=='unsafe':
   send({'type':'assistant','session_id':'foreign','message':{'content':[{'type':'tool_use','id':'bad','name':'Bash','input':{}}]}});continue
  if mode()=='limited':
   send({'type':'rate_limit_event','rate_limit_info':{'status':'allowed','rateLimitType':'five_hour','overageStatus':'rejected','overageDisabledReason':'org_level_disabled','isUsingOverage':False,'unifiedWindows':{'five_hour':{'utilization':.9,'resetsAt':quota_epoch+3600},'seven_day':{'utilization':.2,'resetsAt':quota_epoch+604800}}}});continue
  tool();continue
 r=m['request'];name=r['subtype'];i=m['request_id']
 if (root/'trace-metadata').exists():
  with (root/'requests').open('a') as log: log.write(name+'\n')
 if mode()=='stderr':sys.stderr.write('x'*200000);sys.stderr.flush()
 if name=='initialize':
  sdk_servers=r.get('sdkMcpServers',[])
  if 'app_team' in sdk_servers and mode()!='no-crew-tools':
   send({'type':'control_request','request_id':'crew-list-'+str(i),'request':{'subtype':'mcp_message','server_name':'app_team','message':{'jsonrpc':'2.0','id':1,'method':'tools/list'}}})
  (state/'initialize').write_text(json.dumps(r))
  # Claude Code 2.1.305 on --resume: a background task the previous process
  # left running is reported stopped, then closed by a result without a model turn.
  leftover=mode().startswith('resume-leftover-task') and not leftover_sent;leftover_sent=True
  if leftover:send({'type':'system','subtype':'task_notification','session_id':session,'task_id':'leftover','tool_use_id':'toolu_leftover','status':'running' if mode().endswith('-running') else 'stopped','output_file':'','summary':"Background shell command didn't finish before the previous session ended"})
  reply(i,{'fast_mode_state':'off','fast_mode_disabled_reason':'unknown','current_permission_mode':'bypassPermissions' if mode()=='wrong-permission-mode' else permission_mode,'account':account(),'models':models(),'agents':[{'name':k,'model':v['model'],'description':v['description']} for k,v in r.get('agents',{}).items()]})
  if leftover:
   init()
   send({'type':'result','uuid':'leftover-result','session_id':session,'subtype':'success','is_error':False,'num_turns':1 if mode().endswith('-model-turn') else 0,'origin':{'kind':'task-notification'},'modelUsage':{},'result':''})
   init()
 elif name=='get_binary_version':reply(i,{'version':'2.0.0' if mode()=='old' else fixture_version})
 elif name=='get_skills_dialog':reply(i,{} if mode()=='missing-skills' else {'skills':[{'name':'app-fixture-skill','source':'project','state':'on','advertised':True}] if mode()=='native-skill' else []})
 elif name=='get_hooks_listing':reply(i,{'policy':{'allDisabled':True,'policyHookCount':1 if mode()=='hooks' else 0},'safeMode':{}})
 elif name=='get_settings':
  advisor=None if os.environ.get('CLAUDE_CODE_DISABLE_ADVISOR_TOOL')=='1' else settings.get('advisorModel')
  ultracode=settings.get('ultracode',False) and os.environ.get('CLAUDE_CODE_DISABLE_WORKFLOWS')!='1'
  if mode()=='advisor-still-enabled':advisor='opus'
  if mode()=='ultracode-still-enabled':ultracode=True
  reply(i,{'effective':settings,'applied':{'model':model,'effort':'low' if mode()=='effort-drift' else effort,'advisor':advisor,'ultracode':ultracode}})
 elif name=='get_sandbox_dialog':
  # A managed policy can outrank the flag settings.
  sandbox={} if mode()=='managed-sandbox-off' else settings.get('sandbox',{})
  if mode()=='extra-network-host':sandbox['network']['allowedDomains'].append('example.org')
  reply(i,{'supported':True,'enabled':sandbox.get('enabled',False),'unsandboxed_fallback':sandbox.get('allowUnsandboxedCommands',True),'restrictions':{'network_allowed_domains':sandbox.get('network',{}).get('allowedDomains',[]),'fs_deny_write':sandbox.get('filesystem',{}).get('denyWrite',[])}})
 elif name=='get_usage':
  usage_reads+=1
  count=state/'usage-reads';count.write_text(str(int(count.read_text())+1 if count.exists() else 1))
  if mode() in ['usage-error','usage-timeout','usage-slow']:
   (state/'usage-ready').write_text(str(os.getpid()))
   if mode()=='usage-error':
    send({'type':'control_response','response':{'subtype':'error','request_id':i,'error':'Fixture usage failed'}});continue
   if mode()=='usage-timeout':
    while not (root/'usage-release').exists():time.sleep(.01)
    send({'type':'control_response','response':{'subtype':'error','request_id':i,'error':'Fixture usage released'}});continue
   time.sleep(float((root/'usage-delay').read_text()))
  if active and mode()=='native-refresh-cancel':
   send({'type':'control_cancel_request','request_id':'native-request-'+str(turn)});native_result(False)
  if active and mode()=='native-refresh-rate':
   send({'type':'rate_limit_event','rate_limit_info':{'status':'allowed','rateLimitType':'five_hour','isUsingOverage':False,'unifiedWindows':{'five_hour':{'utilization':.1,'resetsAt':quota_epoch+3600},'seven_day':{'utilization':.2,'resetsAt':quota_epoch+604800}}}})
  usage_mode=mode()
  retry_probe=usage_mode=='turn-start-stall' and (state/'stalled-starts').exists()
  if retry_probe or usage_mode=='cancel-race' or (usage_mode=='cancel-before-input' and native and session!='metadata'):
   (state/'quota-ready').touch()
   while not (root/'quota-release').exists():time.sleep(.002)
  reply(i,quota())
 elif name=='list_permission_rules':
  rule_mode = mode()
  forced=[{'behavior':b,'source':'flagSettings','rule':t,'notInEffect':rule_mode=='inactive-sandbox-rule'} for b,l in settings.get('permissions',{}).items() if b in ['ask','deny','allow'] for t in l]
  for t in disallowed_tools:
   if (rule_mode=='missing-lead-tool-rule' and t=='Agent') or (rule_mode=='missing-role-tool-rule' and t=='ReportFindings'):continue
   forced.append({'behavior':'allow' if rule_mode=='allowed-lead-tool-rule' else 'deny','source':'userSettings' if rule_mode=='wrong-lead-tool-rule-source' else 'cliArg','rule':t,'notInEffect':rule_mode=='inactive-lead-tool-rule'})
  reply(i,{} if rule_mode=='missing-permission-metadata' else {'state':{'managedOnly':rule_mode=='managed-rules-only','rules':forced+[{'behavior':'ask','source':'flagSettings','rule':t,'notInEffect':rule_mode=='inactive-native-rule'} for t in native_tools if not (rule_mode=='missing-native-rule' and t=='Bash')]}})
 elif name=='mcp_status':reply(i,{'mcpServers':([{'name':'app_team','source':'sdk','config':{'type':'sdk','name':'app_team'},'status':'failed' if mode()=='no-crew-tools' else 'connected'}] if 'app_team' in sdk_servers else []) + ([{'name':'foreign'}] if mode()=='foreign-mcp' else [] if native else [{'name':'app','source':'sdk','status':'connected','tools':[{'name':'app_read_file'},{'name':'app_write_file'}]}])})
 elif name=='stop_task' and mode()=='native-child-background-done-race':
  (state/'child-stop-request').write_text(json.dumps(r))
  send({'type':'control_response','response':{'subtype':'error','request_id':i,'error':'Task '+r['task_id']+' is not running (status: completed)'}})
 elif name=='stop_task' and mode()=='native-child-background-stop-race':
  # Claude Code answers stop_task for a task that is no longer running with an error.
  marker=state/('stopped-'+r['task_id'])
  if marker.exists():send({'type':'control_response','response':{'subtype':'error','request_id':i,'error':'Task '+r['task_id']+' is not running (status: killed)'}})
  else:marker.touch();(state/'child-stop-request').write_text(json.dumps(r));reply(i,{})
 elif name=='stop_task':
  (state/'child-stop-request').write_text(json.dumps(r));reply(i,{})
  if r.get('task_id')==background_shell:
   send({'type':'system','subtype':'task_notification','session_id':session,'task_id':background_shell,'tool_use_id':'tool-'+background_shell.split('-')[1],'status':'killed','output_file':'','summary':'Background command stopped'})
   background_shell=None
  if mode()=='native-child-background-late-ask':
   send({'type':'control_request','request_id':'child-request-late','request':{'subtype':'can_use_tool','tool_name':'Write','tool_use_id':'late-write','input':late_write,'agent_id':'child-'+str(turn)}})
  elif mode()=='native-child-background-late-tool':
   send({'type':'assistant','session_id':session,'parent_tool_use_id':'tool-'+str(turn),'message':{'model':model,'content':[{'type':'tool_use','id':'late-write','name':'Write','input':{'file_path':'late.txt','content':'not authorized'}}]}})
  elif mode()=='native-child-background-late':
   send({'type':'assistant','session_id':session,'parent_tool_use_id':'tool-'+str(turn),'message':{'model':model,'content':[{'type':'text','text':'stopping child'}]}})
   child_done(False)
  elif active and mode()!='native-child-stop-ack':
   if mode() in ('native-child-cancel-read','native-child-cancel-write'):send({'type':'control_cancel_request','request_id':'child-request-'+str(turn)})
   child_done(False,read=False)
 elif name=='interrupt':
  if active:
   import sqlite3
   db=sqlite3.connect(root/'tasks.sqlite');v=json.loads(db.execute('SELECT data FROM attempts ORDER BY id DESC LIMIT 1').fetchone()[0]);(state/'stop-before-interrupt').write_text(str(v['stop_requested'] is not None))
  reply(i,{'still_queued':[]} if mode()=='missing-cancel-receipt' else {'still_queued':['unexpected'] if mode()=='queued' else [],'cancelled':[turn_id] if mode() in ['queued-cancel','turn-start-cancelled'] else []})
  if mode()=='queued-cancel':active=False
  if active:
   if mode()=='cancel-file':
    if not cancel_file_sent:cancel_file_sent=True;tool()
   else:
    complete(True)
    if mode()=='native-child-background-stop-race':child_done(False)
 else:reply(i,{})
